#!/bin/bash
# pair-a.sh LOOK OUT FOR-CORE: the released app and Core on a Mac that has Apple's older Git alone, by the install
# command of the README and nothing else: no tmux and no folder of ours, no agents.toolchains. Then "brew install git".
# Only on a machine that is thrown away: its own tmux and Git are taken off, and the Xcodes are moved aside.
set -u
look=$1; out=$2; fc=$3/pair-a.txt
. "$(cd "$(dirname "$0")" && pwd)/walk-lib.sh"
. "$here/pair-lib.sh"

# Every Git a login shell finds, and the version of the first.
gits() { # when
    core 'which -a git; git --version'
    found=$(grep '^/' "$out/said.txt" | awk '!was[$0]++' | tr '\n' ' '); version=$(sed -n 's/^git version //p' "$out/said.txt" | head -1)
    note "$1, a login shell finds $found, the first is $version"
}
# Which Git an agent has, and that it works: a repository and a commit in the agent's own folder.
which_git() { # agent, when
    note "$2, asked in agent $1:"
    agent_says "$1" 'which -a git; git --version; echo shell $$; echo kept=$kept; echo $PATH' || return
    note "$2, agent $1 has: $(grep -m 1 '^/' "$out/agent.txt"), $(grep -m 1 '^git version' "$out/agent.txt")"
    agent_says "$1" 'pwd; git init . 2>&1 | tail -1; date >> seen.txt; git add seen.txt; git -c user.name=Example -c user.email=example@example.com commit -m "from the agent"; echo the commit ended with $?; git log --oneline | cat'
}
start_agent() { # agent, name of the pictures, the line
    core "$3" 200; started=$ended
    ten_later "$2"
    core "$ai status"
    core "$ai access show $1"
    note "$2: the start of agent $1 ended with $started"
    [ "$started" = 0 ] || unanswered "$2: which Git agent $1 has, since it did not start"
}
toolchains() { note "$1, agents.toolchains as Core has it:"; core "$ai config machine get"; }

say "macOS $(sw_vers -productVersion), $(uname -m). $(csrutil status)"
printf '# Trial A: Apple'"'"'s older Git alone. macOS %s, %s, %s\n\n' "$(sw_vers -productVersion)" "$(uname -m)" "$(date)" > "$fc"
limit 20 "$look" metal; "$look" allowed

brew=$(command -v brew) || end "NOT ANSWERED: no Homebrew on this machine" 1
prefix=$("$brew" --prefix); cellar=$prefix/Cellar/git; kept=$HOME/git-kept
gits "as GitHub gives this machine"
say "STAND-IN: this machine loses its own tmux and its own Git. Homebrew and the command line tools stay"
if [ -d "$cellar" ]; then
    # Taken back only if "brew install git" gives none.
    cp -Rp "$cellar" "$kept" || end "NOT ANSWERED: no copy of this machine's own Git" 1
    note "a copy of this machine's own Git is kept: $(ls "$kept" | tr '\n' ' ')"
fi
# What the kept copy needs beside it stays too.
export HOMEBREW_NO_AUTOREMOVE=1
for name in tmux git; do
    if "$brew" list --versions "$name"; then "$brew" uninstall --ignore-dependencies "$name"; fi
done
if [ -e "$brewed" ] || [ -L "$brewed" ]; then
    note "still at $brewed, moved aside: $(ls -l "$brewed")"; sudo mv "$brewed" "$brewed-away"
fi
sudo mkdir -p /Applications/away
for xcode in /Applications/Xcode*.app; do sudo mv "$xcode" /Applications/away/; done
sudo xcode-select --reset
unset DEVELOPER_DIR
note "the developer tools in use: $(xcode-select -p). Xcodes left: $(ls -d /Applications/Xcode*.app 2> /dev/null | tr '\n' ' ')"
gits "before the installer"
apple=$version
[ "$found" = "/usr/bin/git " ] || end "NOT ANSWERED: another Git than Apple's is left here" 1
echo "$apple" | grep -q 'Apple Git' || end "NOT ANSWERED: this Git is not Apple's" 1
echo "$apple" | awk -F'[. ]' '{ exit !($1 < 2 || ($1 == 2 && $2 < 42)) }' || end "NOT ANSWERED: Apple's Git is 2.42 or later here" 1
core 'which -a tmux'
if grep -q '^/' "$out/said.txt"; then end "NOT ANSWERED: a tmux is left here" 1; fi

say "ONE: the install command of the README"
install_pair
tools_folder "after the installer"
station installed

say "TWO: the first profile, made in the app"
start
wait_for 90 terms 'Before you start' || end "NOT ANSWERED: no terms on the screen" 1
go Accept 90 check "to continue|Set up a new|Name your first|can.{1,3}t start yet" || end "NOT ANSWERED: nothing after the terms" 1
sleep 5
page first-page 'Set up a new profile' 'Join a profile from another machine' 'Skip for now' 'Install Git' 'Try again'
tools_folder "after the app's first check"
if button 'Set up a new profile'; then
    go 'Set up a new profile' 60 name 'Name your first' || end "NOT ANSWERED: no page for the profile's name" 1
fi
name_first || end "NOT ANSWERED: the profile was not named in the app, so no agent of it can be asked" 1
sleep 3; page after-the-name 'Check again' 'Skip for now' 'Try again'
flat | grep -qi 'Start your' || unanswered "whether the app comes to \"Start your orchestrator\""
core "$ai profiles list --json"
sock=$(grep -oE '"tmux_socket" *: *"[^"]+"' "$out/said.txt" | head -1 | sed 's/.*"\([^"]*\)"$/\1/')
[ -n "$sock" ] || end "NOT ANSWERED: Core names no tmux socket of a profile" 1
note "the profile's tmux socket: $sock"
who_asks with-a-profile
station with-a-profile
toolchains "before the first agent"

say "THREE: an agent with Apple's Git"
mkdir -p "$HOME/work/one" "$HOME/work/two"
start_agent one one-with-apples-git "$ai start one --dir ~/work/one --runtime shell"
if [ "$started" = 0 ]; then
    agents_tmux
    agent_says one 'kept=since-the-first-start'
    which_git one "with Apple's Git alone"
fi
station one-runs

say "FOUR: brew install git, then the service restarted"
core 'HOMEBREW_NO_AUTO_UPDATE=1 brew install git' 2400
note "\"brew install git\" ended with $ended"
gits "after brew install git"
if [ "$found" = "/usr/bin/git " ]; then
    note "STAND-IN: no other Git came of it, so this machine's own from before is put back and linked by Homebrew"
    if [ -d "$kept" ]; then
        if [ -d "$cellar" ]; then mv "$cellar" "$HOME/git-unfinished"; fi
        cp -Rp "$kept" "$cellar"; "$brew" link --overwrite git
        gits "after the stand-in"
    fi
fi
newer=$version
if [ "$found" = "/usr/bin/git " ]; then unanswered "what a newer Git changes: there is none"; fi
core "$ai service restart" 200
note "\"service restart\" ended with $ended"
ten_later after-the-restart
core "$ai status"
station after-the-restart
if ps -p "$pid" > /dev/null; then see app-after-the-restart; else note "the app does not run any more"; fi
which_git one "after the restart, not started again"

say "FIVE: a new agent, and the first one started again"
start_agent two two-with-the-newer-git "$ai start two --dir ~/work/two --runtime shell"
if [ "$started" = 0 ]; then which_git two "new after the restart"; fi
core "$ai stop one"
note "\"stop one\" ended with $ended"
core "$ai status"
start_agent one one-started-again "$ai start one"
if [ "$started" = 0 ]; then which_git one "stopped and started again"; fi
agents_tmux
toolchains "at the end"
station at-the-end
gits "at the end"
note "Apple's Git was $apple, the newer one is $newer"
page the-app-at-the-end
stop
finish
