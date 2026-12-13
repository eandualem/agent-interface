# Agent Interface defines claude, codex, opencode and agy in a fish terminal it
# starts, through --init-command, after the person's own configuration. Typed
# by hand at a terminal, each one asks whether to start an Agent Interface agent
# instead.

function __agent_interface_has_desktop_marker --argument-names marker
    test -f "$marker" -a ! -L "$marker"; or return 1
    test (string collect < "$marker" 2>/dev/null) = io.github.eandualem.agent-interface
end

function __agent_interface_is_desktop --argument-names p
    set -l depth 0
    while test -L "$p"
        if test $depth -ge 16
            return 0
        end
        set -l target (readlink "$p" 2>/dev/null)
        or return 0
        if string match -q '/*' -- "$target"
            set p "$target"
        else
            set p (string replace -r '/[^/]*$' '' -- "$p")"/$target"
        end
        set depth (math $depth + 1)
    end
    set -l base (string replace -r '.*/' '' -- "$p")
    if test "$base" = agent-interface-desktop
        return 0
    end
    if test "$base" = agent-interface
        set -l dir (string replace -r '/[^/]*$' '' -- "$p")
        if test "$dir" = "$p"
            set dir .
        else if test -z "$dir"
            set dir /
        end
        set -l phys
        if type -q path
            set phys (path resolve -- "$dir" 2>/dev/null)
            or return 0
        else
            set -l prev "$PWD"
            if builtin cd -- "$dir" >/dev/null 2>&1
                set phys (builtin pwd -P 2>/dev/null)
                builtin cd -- "$prev" >/dev/null 2>&1
            else
                return 0
            end
        end
        set -l parent (string replace -r '.*/' '' -- "$phys")
        if test "$parent" = bin
            __agent_interface_has_desktop_marker "$phys/../INSTALLER"; and return 0
        else if string match -q '*/Contents/MacOS' -- "$phys"
            __agent_interface_has_desktop_marker "$phys/../Resources/INSTALLER"; and return 0
        end
    end
    return 1
end

function __agent_interface_find_core
    set -l candidates
    if string match -q '/*' -- "$HOME"
        set -a candidates "$HOME/.local/bin/agent-interface"
    end
    set -l core_dir
    if string match -q '/*' -- "$AGENT_INTERFACE_CORE_DIR"
        set core_dir "$AGENT_INTERFACE_CORE_DIR"
    else if string match -q '/*' -- "$XDG_DATA_HOME"
        set core_dir "$XDG_DATA_HOME/agent-interface-core"
    else if string match -q '/*' -- "$HOME"
        set core_dir "$HOME/.local/share/agent-interface-core"
    end
    if test -n "$core_dir"
        set -a candidates "$core_dir/bin/agent-interface"
    end
    for dir in $PATH
        if test -n "$dir"
            set -a candidates (string trim -r -c '/' -- "$dir")"/agent-interface"
        end
    end
    for cand in $candidates
        if test -f "$cand" -a -x "$cand"; and not __agent_interface_is_desktop "$cand"
            echo "$cand"
            return 0
        end
    end
    return 1
end

function __agent_interface_guard
    set -l tool $argv[1]
    set -l runtime $argv[2]
    set -l label $argv[3]
    set -e argv[1..3]
    set -l cli (__agent_interface_find_core)
    # An agent's own session, a script or pipe, or a machine without a non-desktop
    # agent-interface CLI runs the tool as typed.
    if test -n "$AGENT_INTERFACE_CORE_AGENT"; or not test -t 0; or not test -t 1; or test -z "$cli"
        command $tool $argv
        return
    end
    read -l -P "You are starting $label outside Agent Interface: no skills, policies or messaging. Start it as an Agent Interface agent here instead? [Y/n] " answer
    or return 130
    if string match -qr '^[Nn]' -- $answer
        command $tool $argv
        return
    end
    set -l name (string replace -r '.*/' '' -- $PWD)
    read -l -P "Agent name [$name]: " given
    or return 130
    if test -n "$given"
        set name $given
    end
    if test -z "$name"
        return 1
    end
    "$cli" start --dir "$PWD" --runtime "$runtime" -- "$name"
end

# A function the person defined under one of these names is theirs to keep.
if not functions -q claude
    function claude
        __agent_interface_guard claude claude Claude $argv
    end
end
if not functions -q codex
    function codex
        __agent_interface_guard codex codex Codex $argv
    end
end
if not functions -q opencode
    function opencode
        __agent_interface_guard opencode opencode OpenCode $argv
    end
end
if not functions -q agy
    function agy
        __agent_interface_guard agy antigravity Antigravity $argv
    end
end
