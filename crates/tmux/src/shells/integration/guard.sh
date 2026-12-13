# Agent Interface defines claude, codex, opencode and agy in a terminal it
# starts, after the person's own start-up files. Typed by hand at a terminal,
# each one asks whether to start an Agent Interface agent instead. Read by bash
# and zsh.
# `${1+"$@"}` because bash before 4.4 calls an empty "$@" unbound under `set -u`.

function __agent_interface_has_desktop_marker {
  local marker=$1 line extra
  [ -f "$marker" ] && [ ! -L "$marker" ] || return 1
  {
    IFS= read -r line || [ -n "$line" ]
    [ "$line" = io.github.eandualem.agent-interface ] || return 1
    ! IFS= read -r extra && [ -z "$extra" ]
  } < "$marker" 2>/dev/null
}

function __agent_interface_is_desktop {
  local p=$1 target depth=0 dir
  while [ -L "$p" ]; do
    if [ "$depth" -ge 16 ]; then
      return 0
    fi
    target=$(readlink "$p" 2>/dev/null) || return 0
    case $target in
      /*) p=$target ;;
      *) p=${p%/*}/$target ;;
    esac
    depth=$((depth + 1))
  done
  case ${p##*/} in
    agent-interface-desktop) return 0 ;;
    agent-interface)
      dir=${p%/*}
      if [ "$dir" = "$p" ]; then
        dir=.
      elif [ -z "$dir" ]; then
        dir=/
      fi
      dir=$(CDPATH= builtin cd -P -- "$dir" >/dev/null 2>&1 && builtin pwd -P 2>/dev/null) || return 0
      case ${dir##*/} in
        bin)
          __agent_interface_has_desktop_marker "$dir/../INSTALLER" && return 0
          ;;
        MacOS)
          case $dir in
            */Contents/MacOS)
              __agent_interface_has_desktop_marker "$dir/../Resources/INSTALLER" && return 0
              ;;
          esac
          ;;
      esac
      ;;
  esac
  return 1
}

function __agent_interface_find_core {
  local core_dir= cand rest dir
  case ${HOME-} in
    /*)
      cand="$HOME/.local/bin/agent-interface"
      if [ -f "$cand" ] && [ -x "$cand" ] && ! __agent_interface_is_desktop "$cand"; then
        printf '%s\n' "$cand"
        return 0
      fi
      ;;
  esac
  case ${AGENT_INTERFACE_CORE_DIR-} in
    /*) core_dir=$AGENT_INTERFACE_CORE_DIR ;;
    *)
      case ${XDG_DATA_HOME-} in
        /*) core_dir="$XDG_DATA_HOME/agent-interface-core" ;;
        *)
          case ${HOME-} in
            /*) core_dir="$HOME/.local/share/agent-interface-core" ;;
          esac
          ;;
      esac
      ;;
  esac
  if [ -n "$core_dir" ]; then
    cand="$core_dir/bin/agent-interface"
    if [ -f "$cand" ] && [ -x "$cand" ] && ! __agent_interface_is_desktop "$cand"; then
      printf '%s\n' "$cand"
      return 0
    fi
  fi
  rest="${PATH-}:"
  while [ -n "$rest" ]; do
    dir=${rest%%:*}
    rest=${rest#*:}
    if [ -n "$dir" ]; then
      cand="${dir%/}/agent-interface"
      if [ -f "$cand" ] && [ -x "$cand" ] && ! __agent_interface_is_desktop "$cand"; then
        printf '%s\n' "$cand"
        return 0
      fi
    fi
  done
  return 1
}

function __agent_interface_guard {
  local tool=$1 runtime=$2 label=$3 answer name cli
  shift 3
  # `|| :` so a shell with errexit set doesn't exit when it isn't found.
  cli=$(__agent_interface_find_core 2>/dev/null) || :
  # An agent's own session, a script or pipe, or a machine without a non-desktop
  # agent-interface CLI runs the tool as typed.
  if [ -n "${AGENT_INTERFACE_CORE_AGENT-}" ] || [ ! -t 0 ] || [ ! -t 1 ] ||
    [ -z "$cli" ]; then
    command "$tool" ${1+"$@"}
    return
  fi
  printf '%s' "You are starting $label outside Agent Interface: no skills, policies or messaging. Start it as an Agent Interface agent here instead? [Y/n] "
  IFS= read -r answer || { echo; return 130; }
  case $answer in
    [Nn]*)
      command "$tool" ${1+"$@"}
      return
      ;;
  esac
  name=${PWD##*/}
  printf 'Agent name [%s]: ' "$name"
  IFS= read -r answer || { echo; return 130; }
  if [ -n "$answer" ]; then
    name=$answer
  fi
  if [ -z "$name" ]; then
    return 1
  fi
  "$cli" start --dir "$PWD" --runtime "$runtime" -- "$name"
}

# A function the person defined under one of these names is theirs to keep.
if ! typeset -f claude >/dev/null 2>&1; then
  function claude { __agent_interface_guard claude claude Claude ${1+"$@"}; }
fi
if ! typeset -f codex >/dev/null 2>&1; then
  function codex { __agent_interface_guard codex codex Codex ${1+"$@"}; }
fi
if ! typeset -f opencode >/dev/null 2>&1; then
  function opencode { __agent_interface_guard opencode opencode OpenCode ${1+"$@"}; }
fi
if ! typeset -f agy >/dev/null 2>&1; then
  function agy { __agent_interface_guard agy antigravity Antigravity ${1+"$@"}; }
fi
