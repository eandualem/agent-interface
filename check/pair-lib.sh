# Sourced by a trial of the released pair, after walk-lib.sh. $trial names it, $fc is the file for Core.
# A trial says SEEN and NOT ANSWERED, and nothing of what follows from it.
clt=/Library/Developer/CommandLineTools; away=/Library/Developer/away
brewed=/usr/local/bin/git; starts=$out/starts.txt; tracer=; told=0; came=0; bad=0; pid=; asked=; questions=0
own=$HOME/.local/lib/agent-interface-tools/tmux
ai=agent-interface
mkdir -p "$(dirname "$fc")"; fc=$(cd "$(dirname "$fc")" && pwd)/$(basename "$fc")

# A question without an answer. The trial goes on, and is red at its end.
unanswered() { say "NOT ANSWERED: $*"; printf '# NOT ANSWERED: %s\n\n' "$*" >> "$fc"; bad=1; }
note() { say "SEEN: $*"; printf '# %s  %s\n\n' "$(date +%H:%M:%S)" "$*" >> "$fc"; }
finish() {
    if [ "$bad" = 0 ]; then end "ANSWERED: every question of this trial has an answer above" 0; fi
    end "NOT ANSWERED in part, see above" 1
}
# A line typed as in a person's terminal, a new login shell. Its words, exit code and time go to Core uncut.
core() { # line, seconds
    local began
    began=$(date +%s); printf '%s\n$ %s\n' "$(date +%H:%M:%S)" "$1" >> "$fc"
    # Into a file: a service left running would keep a pipe open.
    person /usr/bin/perl -e 'alarm shift; exec @ARGV or die' "${2:-150}" /bin/zsh -lc "$1" > "$out/said.txt" 2>&1 < /dev/null
    ended=$?
    cat "$out/said.txt" >> "$fc"
    printf '\nexit %s after %s s%s\n\n' "$ended" "$(($(date +%s) - began))" "$([ "$ended" != 142 ] || echo ', out of time')" >> "$fc"
    say "TYPED: $1"; say "exit $ended after $(($(date +%s) - began)) s, its last lines:"
    tail -15 "$out/said.txt" | tr '\r' '\n' | tail -15 | cut -c1-400 | sed 's/^/          | /'
}

# Apple's window that offers the tools, as "look windows" lists it.
apples() { "$look" windows | grep '^Install Command Line'; }
in_front() { "$look" windows | grep '| layer 0 |' | head -1; }
apples_in_front() { in_front | grep -q '^Install Command Line'; }
# A click counted and said, with no second one.
once() { # words
    local at
    at=$(place "$1") || return 1
    clicks=$((clicks + 1)); say "CLICK $clicks: \"$1\" at $at"; "$look" click $at
}
# "Cancel" in Apple's window. Never "Install", which would load gigabytes.
cancel() {
    if ! apples_in_front; then
        say "STAND-IN: Apple's window is behind, and \"open\" brings it to the front"
        open "/System/Library/CoreServices/Install Command Line Developer Tools.app"; sleep 3; picture apples-opened
        apples_in_front || return 1
    fi
    once Cancel || return 1
    for _ in $(seq 15); do apples > /dev/null || return 0; sleep 1; done
    return 1
}
# Every start of a program from here on, with who started it. The system allows this where its protection is off.
trace() {
    local arguments
    for arguments in 'curpsinfo->pr_psargs' '""'; do
        sudo dtrace -q -x switchrate=10hz -n 'proc:::exec-success { printf("%Y|%d|%d|%s|%s\n", walltimestamp, pid, ppid, execname, '"$arguments"'); }' \
            > "$starts" 2>> "$out/trace.txt" &
        tracer=$!
        # It takes more than five seconds to begin. The programs of this loop are the first it can see.
        for _ in $(seq 20); do
            sleep 1; /usr/bin/true
            if [ -s "$starts" ]; then say "every start of a program is written down, with $arguments"; return; fi
        done
        sudo kill "$tracer" 2> /dev/null; tracer=
    done
    unanswered "which programs were started: $(tail -1 "$out/trace.txt")"
}
trap '[ -z "$tracer" ] || sudo kill "$tracer"' EXIT
# git, xcrun, xcode-select and Apple's window from line $1 of the starts on, each with those it came from.
came_from() { # line
    awk -F'|' -v from="$1" '{ was[$2] = $4 " " $5 " (" $2 ")"; parents[$2] = $3 }
        NR > from && $4 ~ /^(git|xcrun|xcode-select|Install Command)/ {
            line = $1 "  " was[$2]; parent = $3
            for (i = 0; i < 6 && parent > 1; i++) {
                line = line " <- " (parent in was ? was[parent] : "(" parent ")"); parent = parents[parent]
            }
            print " " substr(line, 1, 500)
        }' "$starts"
}
# Processes and windows into files, those that matter into the log, and what was started since the last time.
who_asks() { # name
    local lines
    ps -axww -o pid=,ppid=,etime=,command= > "$out/processes-$1.txt"
    "$look" windows > "$out/windows-$1.txt"
    say "SEEN, processes, $1 (pid, parent, age, command):"
    grep -E '[/ ](git|xcrun|xcode-select)( |$)|Install Command Line|Agent Interface|/agent-interface( |$)|[t]mux.* -S ' "$out/processes-$1.txt" |
        grep -v 'check/pair-' | cut -c1-300
    [ -n "$tracer" ] || return 0
    sleep 1; lines=$(wc -l < "$starts" | tr -d ' ')
    say "SEEN, started since the last list, git, xcrun, xcode-select and Apple's window:"
    came_from "$told" | tee "$out/asked-$1.txt"
    told=$lines
}
# How often each was started up to now, each process once however often it became another program.
counts() { # when
    note "$1, started since the installer: $(for name in git xcrun xcode-select; do
        printf '%s %s times, ' "$name" "$(awk -F'|' -v name="$name" '$4 == name { print $2 }' "$starts" | sort -u | grep -c .)"
    done)Apple's window seen $came times with no click that asked for it"
    came_from 0 > "$out/asked-in-all.txt"
    { echo '# each with those it came from:'; cat "$out/asked-in-all.txt"; echo; } >> "$fc"
}
# Apple's window where no click asked for it: told with who asked. It goes, so that the next one is seen too.
unasked() { # when
    apples > /dev/null || { say "SEEN, $1: no window of Apple's"; return 0; }
    came=$((came + 1)); picture "apples-$1"
    note "APPLE'S WINDOW, $1, and no click asked for it: $(apples). In front: $(in_front)"
    who_asks "apples-$1"
    cancel || end "NOT ANSWERED: Apple's window does not go with \"Cancel\"" 1
    # What is typed later goes to the program in front.
    if [ -n "$pid" ]; then person open "$app"; sleep 1; fi
}
# Before each picture of any wait: Apple's window would lie over the app's, and only the one in front is read.
eval "picture$(declare -f see | sed '1s/^see//')"
see() { # name
    if [ -z "$asked" ] && apples > /dev/null; then unasked "before-$1-$count"; fi
    picture "$1"
}
# Windows, processes and a picture, about ten seconds after something was done.
ten_later() { # name
    sleep 10; picture "$1"
    say "SEEN 10 s later, $1. Windows: $("$look" windows | grep '| layer 0 |' | tr '\n' '/')"
    unasked "$1"; who_asks "$1"
}
# What Core says of this machine, and what its question itself started.
station() { # name
    printf '# ---- %s\n\n' "$1" >> "$fc"; say "---- $1"
    who_asks "$1"
    core "$ai doctor"
    sleep 2; unasked "after-doctor-$1"; who_asks "after-doctor-$1"
}
tools_folder() { # when
    note "$1, $(dirname "$own"): $(ls -la "$(dirname "$own")" 2>&1 | tr '\n' '/')"
}
# The page the app shows, whole, and which of these buttons it has.
page() { # name, buttons...
    see "$1"; note "the app's page, $1: $(flat)"; shift
    for name in "$@"; do
        if button "$name"; then note "it offers \"$name\""; else note "\"$name\" was not read there"; fi
    done
}

# 1. The install command as a person runs it, and what it did.
install_pair() {
    local bundle shell
    core "$(cat "$here/install-command.sh")" 420
    [ "$ended" = 0 ] || end "NOT ANSWERED: the install command ended with $ended" 1
    cp "$out/said.txt" "$out/install.txt"
    for folder in Applications .local/bin .local/lib Library/LaunchAgents; do
        core "ls -la@e ~/$folder"
    done
    core '~/Applications/"Agent Interface.app"/Contents/MacOS/agent-interface-desktop --version'
    grep -q '0\.5\.6$' "$out/said.txt" || end "NOT ANSWERED: the app is not 0.5.6" 1
    core '~/.local/bin/agent-interface --version'
    grep -q '0\.5\.6$' "$out/said.txt" || end "NOT ANSWERED: Core is not 0.5.6" 1
    for bundle in "Agent Interface.app" "Agent Interface Core.app"; do
        core "codesign --verify --strict --verbose=2 ~/Applications/'$bundle'"
        core "ls -ld@ ~/Applications/'$bundle'"
    done
    if ps -axww -o command= | grep -E '^[^ ]*/agent-interface( |$)|MacOS/[A]gentInterfaceCore' > "$out/core-runs.txt"; then
        note "after the installer a process of Core runs: $(tr '\n' '/' < "$out/core-runs.txt")"
    else
        note "after the installer no process of Core runs"
    fi
    core 'command -v agent-interface'
    if [ "$ended" = 0 ]; then
        note "a new login shell finds agent-interface by its name"
    else
        ai='~/.local/bin/agent-interface'
        note "a new login shell does NOT find agent-interface by its name. From here on it is typed as $ai"
    fi
    note "the shell's start files of this account: $(ls -a "$HOME" | grep -E '^\.(zsh|zprofile|profile|bash)' | tr '\n' ' ')"
    core 'echo $PATH'
}
# The server of the app's own panes: which program it is, and whether that is the one the app brings.
app_tmux() { # when
    local line program
    line=$(ps -axww -o pid=,command= | grep -E '[t]mux.* -S ' | head -1)
    [ -n "$line" ] || { unanswered "$1: no server of tmux runs"; return; }
    program=$(ps -o comm= -p "$(echo "$line" | awk '{ print $1 }')")
    note "$1, the server: $line. Its program: $program, $("$program" -V 2>&1)"
    if cmp -s "$program" "$app/Contents/Helpers/tmux"; then note "it is the same file as the one in the app's package"
    else note "it is NOT the same file as the one in the app's package"; fi
}
# A shell agent asked in its own pane. $sock is the profile's tmux socket.
# STAND-IN: the keys come from tmux's send-keys, not from a person's keyboard.
agent_says() { # agent, line
    local id t=("$own" -u -N -S "$sock")
    # Each question has a number: the answer to an earlier one may still be in the pane's history.
    questions=$((questions + 1))
    id=$("${t[@]}" list-sessions -F '#{session_id} #{session_name}' 2>> "$out/tmux.txt" | grep -E "[^a-z]$1([^a-z]|\$)" | head -1 | cut -d' ' -f1)
    [ -n "$id" ] || { unanswered "what agent $1 says to: $2. Its session is not there: $("${t[@]}" list-sessions 2>&1 | tr '\n' '/')"; return 1; }
    "${t[@]}" send-keys -t "$id:" "clear; echo asked-\$((6*7))-$questions; $2; echo done-\$((6*7))-$questions" Enter
    for _ in $(seq 60); do
        "${t[@]}" capture-pane -p -J -S -200 -t "$id:" > "$out/pane.txt" 2>> "$out/tmux.txt"
        if grep -q "^done-42-$questions" "$out/pane.txt"; then
            sed -n "/^asked-42-$questions/,/^done-42-$questions/p" "$out/pane.txt" | sed '1d;$d' > "$out/agent.txt"
            { printf '%s\nin agent %s: %s\n' "$(date +%H:%M:%S)" "$1" "$2"; cat "$out/agent.txt"; echo; } >> "$fc"
            say "SEEN in agent $1:"; grep . "$out/agent.txt" | cut -c1-300 | sed 's/^/          | /'
            return 0
        fi
        sleep 1
    done
    unanswered "what agent $1 says to: $2. Its screen: $(grep . "$out/pane.txt" | tail -8 | tr '\n' '/')"; return 1
}
# The program that runs the agents' server.
agents_tmux() {
    local server
    server=$("$own" -u -N -S "$sock" display-message -p '#{pid}' 2>> "$out/tmux.txt")
    [ -n "$server" ] || { unanswered "which tmux runs the agents' server"; return; }
    note "the agents' server: $(ps -o comm= -p "$server"), version $("$own" -u -N -S "$sock" display-message -p '#{version}')"
}
